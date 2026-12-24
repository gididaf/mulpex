<script lang="ts">
  // The side panel: a column right of the terminal with five fixed tabs,
  // Board ⌘⇧B · Docs ⌘⇧F · Roles ⌘⇧L · Pins ⌘⇧P · Explain ⌘⇧E. The Board is the project's, with its
  // open async questions in a strip on top (⌘⇧A opens one), and so are the Docs and the Roles; Pins and Explain
  // show the focused instance's content. Always
  // shown — neither a tab nor the panel closes.
  //
  // A real column, so the terminal narrows instead of being covered. That
  // resizes every PTY (one geometry — docs/rendering.md), which is why it is one
  // column for the whole app, never per instance, and why a drag of its edge
  // only commits its width on release.
  import { activeProjectHandle, activeId } from "../stores";
  import { rightPanel, setTab, setPanelFrac, clampFrac, resetPanelWidth, tabsWidth, type PanelTab } from "../rightPanel";
  import { boards, unreadCount, proposalCount } from "../board";
  import { pins, pinKey } from "../pins";
  import { explains, explainKey, isStreaming } from "../explain";
  import { THEME, terminals } from "../terminals";
  import BoardTab from "./BoardTab.svelte";
  import DocsTab from "./DocsTab.svelte";
  import { docs, pageCount } from "../docs";
  import RolesTab from "./RolesTab.svelte";
  import { activeRoles, waiting } from "../roles";
  import PinsTab from "./PinsTab.svelte";
  import ExplainTab from "./ExplainTab.svelte";
  import { questions, countIn } from "../questions";

  /** The row the panel shares with the terminal, to turn a drag into a fraction. */
  let { row }: { row: HTMLElement | undefined } = $props();

  const h = $derived($activeProjectHandle);
  const id = $derived($activeId);

  /** Cards a claude changed since the user last opened them, plus column
   *  proposals waiting for an answer. */
  const boardCount = $derived(h != null ? unreadCount($boards.get(h)) + proposalCount($boards.get(h)) : 0);
  const qCount = $derived(h != null ? countIn($questions, h) : 0);
  const docCount = $derived(h != null ? pageCount($docs.get(h)) : 0);
  const roleCount = $derived(waiting($activeRoles));
  const pinCount = $derived(h != null && id != null ? ($pins.get(pinKey(h, id))?.length ?? 0) : 0);
  const ex = $derived(h != null && id != null ? $explains.get(explainKey(h, id)) : undefined);

  const TABS: { tab: PanelTab; label: string; keys: string }[] = [
    { tab: "board", label: "Board", keys: "⌘⇧B" },
    { tab: "docs", label: "Docs", keys: "⌘⇧F" },
    { tab: "roles", label: "Roles", keys: "⌘⇧L" },
    { tab: "pins", label: "Pins", keys: "⌘⇧P" },
    { tab: "explain", label: "Explain", keys: "⌘⇧E" },
  ];

  function pick(tab: PanelTab) {
    setTab(tab);
    terminals.refocus();
  }

  /** Puts the keys under the tab names only when one line really doesn't fit.
   *  Measured, not a fixed width: the counters change how much room it takes.
   *  Each layout is tried and read in one go, so it never paints. Counters get
   *  a tighter one-line layout first: the default width is exact without them. */
  function fitTabs(el: HTMLElement) {
    const over = () => el.scrollWidth > el.clientWidth;
    const fit = () => {
      el.removeAttribute("data-stacked");
      el.removeAttribute("data-tight");
      if (over() && el.querySelector(".count, .dot")) el.setAttribute("data-tight", "");
      if (over()) {
        el.removeAttribute("data-tight");
        el.setAttribute("data-stacked", "");
      }
    };
    // The default panel width: the tabs on one line, without their counters.
    const panel = el.closest<HTMLElement>(".panel");
    if (panel && el.firstElementChild && el.lastElementChild) {
      let w = el.lastElementChild.getBoundingClientRect().right - el.firstElementChild.getBoundingClientRect().left;
      for (const c of el.querySelectorAll<HTMLElement>(".count, .dot"))
        w -= c.getBoundingClientRect().width + parseFloat(getComputedStyle(c.parentElement!).columnGap);
      const around = panel.getBoundingClientRect().width - el.getBoundingClientRect().width;
      if (w > 0) tabsWidth.set(Math.ceil(w + around));
    }
    const size = new ResizeObserver(fit);
    size.observe(el);
    const content = new MutationObserver(fit);
    content.observe(el, { childList: true, characterData: true, subtree: true });
    return {
      destroy() {
        size.disconnect();
        content.disconnect();
      },
    };
  }

  // ── resize by dragging the left edge ─────────────────────────────────────
  // A ghost line follows the pointer; the width (and so every PTY's size)
  // changes once, on release.
  let ghostX: number | null = $state(null);
  let downX = 0;

  function fracAt(clientX: number): number {
    if (!row) return 0.3;
    const r = row.getBoundingClientRect();
    return clampFrac((r.right - clientX) / r.width);
  }

  function ondown(e: PointerEvent) {
    if (e.button !== 0 || !row) return;
    e.preventDefault();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    ghostX = downX = e.clientX;
  }
  function onmove(e: PointerEvent) {
    if (ghostX == null || !row) return;
    const r = row.getBoundingClientRect();
    ghostX = r.right - fracAt(e.clientX) * r.width;
  }
  function onup(e: PointerEvent) {
    if (ghostX == null) return;
    ghostX = null;
    // A click is not a drag (a double-click resets the width).
    if (Math.abs(e.clientX - downX) < 3) return;
    setPanelFrac(fracAt(e.clientX));
    terminals.refocus();
  }
</script>

<aside class="panel" aria-label="Side panel" style="--pin-bg:{THEME.background};--pin-fg:{THEME.foreground};">
  <div
    class="grip"
    role="separator"
    aria-orientation="vertical"
    title="Drag to resize, double-click for the default width"
    onpointerdown={ondown}
    onpointermove={onmove}
    onpointerup={onup}
    ondblclick={() => {
      resetPanelWidth();
      terminals.refocus();
    }}
    onpointercancel={() => (ghostX = null)}
  ></div>
  <header>
    <div class="tabs" role="tablist" use:fitTabs>
      {#each TABS as t (t.tab)}
        <button
          role="tab"
          class="tab"
          class:on={$rightPanel.tab === t.tab}
          aria-selected={$rightPanel.tab === t.tab}
          title={t.keys}
          onclick={() => pick(t.tab)}
        >
          {t.label}<span class="keys"><span class="paren">(</span>{t.keys}<span class="paren">)</span></span>
          {#if t.tab === "board" && boardCount}<span class="count" title="Cards a claude updated since you last opened them, and column changes waiting for you">{boardCount}</span>{/if}
          {#if t.tab === "board" && qCount}<span class="count q" title="Open async questions in this project (⌘⇧A opens the first)">?{qCount}</span>{/if}
          {#if t.tab === "docs" && docCount}<span class="count dim">{docCount}</span>{/if}
          {#if t.tab === "roles" && roleCount}<span class="count" title="Role drafts waiting for you, and roles that changed since you looked">{roleCount}</span>{/if}
          {#if t.tab === "pins" && pinCount}<span class="count dim">{pinCount}</span>{/if}
          {#if t.tab === "explain" && ex}<span class="dot" class:live={isStreaming(ex)}></span>{/if}
        </button>
      {/each}
    </div>
  </header>
  <div class="body">
    {#if $rightPanel.tab === "board"}
      <BoardTab />
    {:else if $rightPanel.tab === "roles"}
      <RolesTab />
    {:else if $rightPanel.tab === "pins"}
      <PinsTab />
    {:else if $rightPanel.tab === "explain"}
      <ExplainTab />
    {/if}
    <!-- Never unmounted: its open pages would reload. -->
    <DocsTab on={$rightPanel.tab === "docs"} />
  </div>
</aside>
{#if ghostX != null}
  <div class="ghost" style="left:{ghostX}px"></div>
{/if}

<style>
  .panel {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    height: 100%;
    background: var(--bg-elev);
    color: var(--text);
    border-left: 1px solid var(--border);
  }
  .grip {
    position: absolute;
    top: 0;
    bottom: 0;
    left: -3px;
    width: 6px;
    cursor: col-resize;
    z-index: 2;
  }
  .grip:hover {
    background: var(--border-focus);
  }
  .ghost {
    position: fixed;
    top: 0;
    bottom: 0;
    width: 2px;
    margin-left: -1px;
    background: var(--accent);
    z-index: 50;
    pointer-events: none;
  }
  header {
    display: flex;
    align-items: stretch;
    justify-content: space-between;
    gap: 0.4rem;
    padding: 0 0.5rem 0 0.4rem;
    border-bottom: 1px solid var(--border);
  }
  .tabs {
    display: flex;
    flex: 1;
    min-width: 0;
    overflow: hidden;
    /* A size container: its width comes from the header (flex: 1), never
       from the tabs inside it. */
    container-type: inline-size;
  }
  /* Each tab shows its key, e.g. "Board (⌘⇧B)". Where the five don't fit on one
     line (`fitTabs`) the keys go under the names; they are never hidden. */
  .keys {
    margin-inline-start: -0.15rem;
    font-weight: 400;
    opacity: 0.75;
  }
  .tabs:global([data-tight]) .tab {
    gap: 0.2rem;
    padding-inline: 0.35rem;
  }
  .tabs:global([data-tight]) .keys {
    margin-inline-start: 0;
  }
  .tabs:global([data-tight]) .paren,
  .tabs:global([data-stacked]) .paren {
    display: none;
  }
  .tabs:global([data-stacked]) .tab {
    position: relative;
    padding-bottom: 1.15rem;
  }
  .tabs:global([data-stacked]) .keys {
    position: absolute;
    left: 0.55rem;
    bottom: 0.25rem;
    margin: 0;
    font-size: 0.66rem;
    line-height: 1;
  }
  @container (max-width: 21rem) {
    .tab {
      padding-inline: 0.3rem !important;
    }
    .tabs:global([data-stacked]) .keys {
      left: 0.3rem;
    }
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    border: none;
    border-bottom: 2px solid transparent;
    background: none;
    color: var(--text-faint);
    font-size: 0.8rem;
    font-weight: 600;
    padding: 0.5rem 0.55rem 0.4rem;
    white-space: nowrap;
  }
  .tab:hover {
    color: var(--text-dim);
  }
  .tab.on {
    color: var(--text);
    border-bottom-color: var(--accent);
  }
  .count {
    min-width: 1.1rem;
    padding: 0 0.3rem;
    border-radius: 0.6rem;
    background: var(--accent);
    color: var(--bg);
    font-size: 0.7rem;
    line-height: 1.1rem;
    text-align: center;
  }
  .count.q {
    background: var(--dot-needs);
    color: #2a0a0d;
  }
  .count.dim {
    background: var(--border);
    color: var(--text-dim);
  }
  .dot {
    width: 0.4rem;
    height: 0.4rem;
    border-radius: 50%;
    background: var(--text-faint);
  }
  .dot.live {
    background: var(--dot-working);
  }
  .body {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
</style>
