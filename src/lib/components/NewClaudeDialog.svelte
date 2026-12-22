<script lang="ts">
  // ⌘T while the project has unfinished saves (⌘S marked them IN PROGRESS, and
  // no row has them open): start a new claude, or continue one of them. Never
  // opens otherwise — App.svelte's `newClaude` decides. docs/saves.md.
  //
  // Made for the keyboard. "New claude" is selected first, so ⌘T Enter is a new
  // claude; a second ⌘T is one too (App.svelte).
  import { onMount } from "svelte";
  import { loadSave, setSaveInProgress } from "../ipc";
  import type { LoadResult, ProjectHandle, SavedSession } from "../ipc";
  import { savedWhen } from "../saveTime";

  let {
    handle,
    saves,
    onclose,
    onnew,
    onloaded,
  }: {
    handle: ProjectHandle;
    saves: SavedSession[];
    onclose: () => void;
    onnew: () => void;
    onloaded: (r: LoadResult) => void;
  } = $props();

  /** 0 is "New claude"; save `i` is row `i + 1`. */
  let sel = $state(0);
  /** Marked done here. They stay listed until the popup closes, so D undoes it. */
  let done = $state<Record<string, boolean>>({});
  let error = $state<string | null>(null);
  let busy = $state(false);
  let sheet: HTMLDivElement | undefined = $state();
  let list: HTMLDivElement | undefined = $state();

  const count = $derived(saves.length + 1);

  // The sheet holds the keyboard: keys must not go on to the terminal behind it.
  onMount(() => sheet?.focus());

  function select(i: number) {
    sel = (i + count) % count;
    list?.children[sel]?.scrollIntoView({ block: "nearest" });
  }

  async function choose(i: number) {
    if (busy || i >= count) return;
    busy = true;
    sel = i;
    if (i === 0) return onnew();
    try {
      onloaded(await loadSave(handle, saves[i - 1].id));
    } catch (e) {
      error = String(e);
      busy = false;
    }
  }

  async function toggleDone() {
    const s = saves[sel - 1];
    if (!s || busy) return;
    busy = true;
    try {
      await setSaveInProgress(handle, s.id, !!done[s.id]);
      done[s.id] = !done[s.id];
      error = null;
    } catch (e) {
      error = String(e);
    }
    busy = false;
  }

  function onKey(e: KeyboardEvent) {
    // ⌘ and Ctrl chords are the app's own.
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    // By `code`: D has to work on the Hebrew layout too.
    const digit = /^(?:Digit|Numpad)([1-9])$/.exec(e.code)?.[1];
    if (e.key === "Escape") onclose();
    else if (e.key === "Enter") {
      if (!e.repeat) void choose(sel);
    } else if (e.key === "ArrowDown" || (e.key === "Tab" && !e.shiftKey)) select(sel + 1);
    else if (e.key === "ArrowUp" || e.key === "Tab") select(sel - 1);
    else if (e.code === "KeyD") {
      if (!e.repeat) void toggleDone();
    } else if (digit) {
      if (!e.repeat) void choose(Number(digit));
    } else return;
    e.preventDefault();
  }

  /** Real movement only: a popup opening, or a list scrolling, under a resting
   *  pointer must not move the selection off what Enter is about to choose. */
  function hover(e: MouseEvent, i: number) {
    if (e.movementX || e.movementY) sel = i;
  }
</script>

<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    bind:this={sheet}
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="New claude, or continue a session"
    onclick={(e) => {
      e.stopPropagation();
      sheet?.focus();
    }}
    onkeydown={onKey}
  >
    <div class="label">New claude, or continue where you stopped?</div>
    {#if error}
      <div class="error" dir="auto">{error}</div>
    {/if}
    <div class="list" bind:this={list}>
      <button class="item new" class:sel={sel === 0} tabindex="-1" onmousemove={(e) => hover(e, 0)} onclick={() => void choose(0)}>
        <span class="num">+</span>
        <span class="text"><span class="title">New claude</span></span>
      </button>
      {#each saves as s, i (s.id)}
        <button
          class="item"
          class:sel={sel === i + 1}
          class:done={done[s.id]}
          data-id={s.id}
          tabindex="-1"
          onmousemove={(e) => hover(e, i + 1)}
          onclick={() => void choose(i + 1)}
        >
          <span class="num">{i < 9 ? i + 1 : ""}</span>
          <span class="text">
            <span class="top">
              <span class="title" dir="auto">{s.title}</span>
              {#if done[s.id]}<span class="badge">DONE</span>{/if}
              <span class="when">{savedWhen(s.saved_at)}</span>
            </span>
            <!-- Always Hebrew, so RTL even when they open with an English word. -->
            {#if s.description}<span class="about" dir="rtl">{s.description}</span>{/if}
            {#if s.waiting_for && !done[s.id]}<span class="waiting" dir="rtl">{s.waiting_for}</span>{/if}
          </span>
        </button>
      {/each}
    </div>
    <div class="hint">
      ↑↓ to choose · Enter to open · 1–{Math.min(9, saves.length)} to continue one{#if sel > 0}{" "}· D to mark it {done[saves[sel - 1].id] ? "in progress again" : "done"}{/if} · Esc to cancel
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
    width: min(40rem, 92vw);
    max-height: 84vh;
    display: flex;
    flex-direction: column;
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
    outline: none;
  }
  .label {
    margin-bottom: 0.6rem;
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .error {
    margin-bottom: 0.5rem;
    color: var(--danger, #e06c75);
    font-size: 0.82rem;
    overflow-wrap: anywhere;
  }
  .list {
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
  }
  .item {
    flex: none;
    display: flex;
    align-items: baseline;
    gap: 0.6rem;
    padding: 0.5rem 0.6rem;
    background: none;
    color: var(--text);
    border: 1px solid transparent;
    border-radius: 6px;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .item.sel {
    background: var(--bg);
    border-color: var(--border-focus);
  }
  .num {
    flex: none;
    width: 1rem;
    color: var(--text-faint);
    font-size: 0.8rem;
    text-align: center;
  }
  .new .num {
    color: var(--accent);
    font-size: 1rem;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  .top {
    display: flex;
    align-items: baseline;
    gap: 0.5rem;
  }
  .title {
    min-width: 0;
    font-weight: 600;
    font-size: 0.95rem;
    overflow-wrap: anywhere;
  }
  .when {
    flex: none;
    margin-left: auto;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
  .about,
  .waiting {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    margin-top: 0.2rem;
    font-size: 0.84rem;
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .about {
    color: var(--text-dim);
  }
  .waiting {
    color: var(--warn, #e0a34a);
  }
  .done .title,
  .done .about {
    opacity: 0.55;
  }
  .badge {
    flex: none;
    padding: 0 0.35rem;
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--text-dim);
    font-size: 0.62rem;
    font-weight: 600;
    letter-spacing: 0.04em;
  }
  .hint {
    margin-top: 0.7rem;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
</style>
