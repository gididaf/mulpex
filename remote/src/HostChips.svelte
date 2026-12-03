<script lang="ts">
  // The computers this phone is paired with, as the desktop's host switcher:
  // one chip each with its badges (green idle, red needs you) and a
  // connection dot. Tap switches; a long press (or right-click) opens
  // Rename / Remove; "+" adds one from its pairing link.
  import type { LinkState } from "./link";

  export type Chip = { id: string; title: string; state: LinkState; needs: number; ready: number };

  let {
    hosts,
    active,
    onpick,
    onadd,
    onrename,
    onremove,
  }: {
    hosts: Chip[];
    active: string | null;
    onpick: (id: string) => void;
    /** Pair from a pasted link; resolves with why not, or null. */
    onadd: (link: string) => string | null;
    onrename: (id: string, name: string) => void;
    onremove: (id: string) => void;
  } = $props();

  let menu = $state<string | null>(null);
  let adding = $state(false);
  let pasted = $state("");
  let addError = $state<string | null>(null);

  // A long press opens the menu, and the click that follows it must not
  // also switch host.
  let timer: ReturnType<typeof setTimeout> | null = null;
  let pressed = false;
  function down(id: string) {
    pressed = false;
    timer = setTimeout(() => {
      pressed = true;
      menu = id;
      navigator.vibrate?.(10);
    }, 450);
  }
  function up() {
    if (timer) clearTimeout(timer);
    timer = null;
  }
  function click(id: string) {
    if (pressed) {
      pressed = false;
      return;
    }
    onpick(id);
  }

  function add() {
    addError = onadd(pasted.trim());
    if (!addError) {
      adding = false;
      pasted = "";
    }
  }

  const menuHost = $derived(hosts.find((h) => h.id === menu));
</script>

<nav class="hosts">
  {#each hosts as h (h.id)}
    <button
      class="chip"
      class:active={h.id === active}
      onpointerdown={() => down(h.id)}
      onpointerup={up}
      onpointerleave={up}
      onpointercancel={up}
      oncontextmenu={(e) => {
        e.preventDefault();
        up();
        menu = h.id;
      }}
      onclick={() => click(h.id)}
    >
      <span class="dot {h.state}"></span>
      <span class="name" dir="auto">{h.title}</span>
      {#if h.ready > 0}<span class="badge ready">{h.ready}</span>{/if}
      {#if h.needs > 0}<span class="badge needs">{h.needs}</span>{/if}
    </button>
  {/each}
  <button class="chip add" aria-label="Add a computer" onclick={() => ((adding = !adding), (addError = null))}>+</button>
</nav>

{#if adding}
  <div class="sheet">
    <p>
      On the other computer, open Remote Control in Mulpex (⌘⇧O, or Super+Shift+O on Linux; for a
      remote host, on its tab), press <b>Copy link</b>, and paste it here.
    </p>
    <div class="row">
      <input placeholder="Pairing link" bind:value={pasted} autocomplete="off" autocapitalize="off" />
      <button class="primary" disabled={!pasted.trim()} onclick={add}>Pair</button>
    </div>
    {#if addError}<div class="err" dir="auto">{addError}</div>{/if}
    <button class="link" onclick={() => (adding = false)}>Cancel</button>
  </div>
{/if}

{#if menuHost}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="scrim" onclick={() => (menu = null)}>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="menu" onclick={(e) => e.stopPropagation()}>
      <div class="mtitle" dir="auto">{menuHost.title}</div>
      <button
        onclick={() => {
          const name = prompt("Name for this computer on this phone", menuHost.title);
          if (name != null) onrename(menuHost.id, name.trim());
          menu = null;
        }}>Rename</button
      >
      <button
        class="danger"
        onclick={() => {
          if (confirm(`Remove ${menuHost.title} from this phone? You'd have to pair it again.`)) onremove(menuHost.id);
          menu = null;
        }}>Remove</button
      >
      <button onclick={() => (menu = null)}>Cancel</button>
    </div>
  </div>
{/if}

<style>
  .hosts {
    display: flex;
    gap: 0.4rem;
    overflow-x: auto;
    padding: 0.45rem 0.9rem 0.2rem;
    scrollbar-width: none;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
    flex: none;
    max-width: 60vw;
    padding: 0.3rem 0.7rem;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: 0.88rem;
    -webkit-user-select: none;
    user-select: none;
    -webkit-touch-callout: none;
  }
  .chip.active {
    border-color: var(--accent);
    background: var(--bg-elev);
    font-weight: 600;
  }
  .chip.add {
    color: var(--label);
    min-width: 2.2rem;
    justify-content: center;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dot {
    width: 0.5rem;
    height: 0.5rem;
    border-radius: 50%;
    background: var(--label);
    flex: none;
  }
  .dot.online {
    background: var(--green);
  }
  .dot.mac-offline,
  .dot.unpaired {
    background: var(--red);
  }
  .badge {
    min-width: 1.1rem;
    padding: 0 0.3rem;
    border-radius: 999px;
    font-size: 0.75rem;
    font-weight: 600;
    text-align: center;
  }
  .badge.ready {
    background: var(--green);
    color: var(--on-green);
  }
  .badge.needs {
    background: var(--red);
    color: var(--on-red);
  }
  .sheet {
    margin: 0.4rem 0.9rem;
    padding: 0.7rem;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elev);
    font-size: 0.9rem;
  }
  .sheet p {
    margin: 0 0 0.6rem;
  }
  .row {
    display: flex;
    gap: 0.4rem;
  }
  .row input {
    flex: 1;
    min-width: 0;
    padding: 0.45rem 0.6rem;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg);
    color: var(--text);
    font: inherit;
  }
  .primary {
    padding: 0.45rem 0.9rem;
    border: 0;
    border-radius: 8px;
    background: var(--accent);
    color: #fff;
    font: inherit;
  }
  .primary:disabled {
    opacity: 0.5;
  }
  .link {
    margin-top: 0.4rem;
    border: 0;
    background: none;
    color: var(--accent);
    font: inherit;
    padding: 0;
  }
  .err {
    margin-top: 0.4rem;
    color: var(--red);
  }
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 20;
    background: rgb(0 0 0 / 0.35);
    display: flex;
    align-items: flex-end;
  }
  .menu {
    width: 100%;
    padding: 0.5rem 0.9rem calc(0.9rem + env(safe-area-inset-bottom));
    background: var(--bg);
    border-radius: 14px 14px 0 0;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
  }
  .mtitle {
    padding: 0.4rem 0;
    color: var(--label);
    text-align: center;
    font-size: 0.9rem;
  }
  .menu button {
    padding: 0.7rem;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elev);
    color: var(--text);
    font: inherit;
  }
  .menu .danger {
    color: var(--red);
  }
</style>
