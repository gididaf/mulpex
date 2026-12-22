<script lang="ts">
  // One quoted selection in the Explain tab: 3 lines, a click shows the rest.
  let { text, onremove }: { text: string; onremove?: () => void } = $props();

  let open = $state(false);
  let textEl: HTMLDivElement | undefined = $state();
  let width = $state(0);
  /** Cut off now, or opened from being cut off: only then is it a button. */
  let long = $state(false);
  $effect(() => {
    void width;
    void text;
    if (textEl && !open) long = textEl.scrollHeight > textEl.clientHeight + 1;
  });

  function toggle() {
    // Dragging over the quote selects it; that is not a click on it.
    if (long && getSelection()?.isCollapsed !== false) open = !open;
  }
  function onkeydown(e: KeyboardEvent) {
    if (!long || (e.key !== "Enter" && e.key !== " ")) return;
    e.preventDefault();
    open = !open;
  }
</script>

<div class="quote">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_static_element_interactions -->
  <div
    class="quote-text"
    class:clamp={!open}
    class:long
    role={long ? "button" : undefined}
    tabindex={long ? 0 : undefined}
    aria-expanded={long ? open : undefined}
    title={long ? (open ? "Show less" : "Show all") : undefined}
    bind:this={textEl}
    bind:clientWidth={width}
    onclick={toggle}
    {onkeydown}
  >{text}</div>
  {#if onremove}<button class="x" title="Remove quote" aria-label="Remove quote" onclick={onremove}>✕</button>{/if}
</div>

<style>
  .quote {
    display: flex;
    align-items: flex-start;
    gap: 0.3rem;
    padding-inline-start: 0.55rem;
    border-inline-start: 3px solid var(--accent);
    color: var(--text-dim);
    font-size: 0.82rem;
    line-height: 1.45;
  }
  /* Each line takes its own direction, as in the terminal it came from. */
  .quote-text {
    flex: 1;
    min-width: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
    text-align: start;
  }
  /* Not `-webkit-line-clamp`: under it WebKit reports scrollHeight equal to
     clientHeight, so a cut-off quote could not be told from a short one. */
  .clamp {
    max-height: calc(3 * 1.45em);
    overflow: hidden;
  }
  .clamp.long {
    -webkit-mask-image: linear-gradient(#000 55%, rgb(0 0 0 / 0.25));
    mask-image: linear-gradient(#000 55%, rgb(0 0 0 / 0.25));
  }
  .long {
    cursor: pointer;
  }
  .x {
    flex: none;
    border: none;
    background: none;
    color: var(--text-dim);
    font-size: 0.75rem;
    padding: 0.1rem 0.3rem;
    border-radius: 4px;
  }
  .x:hover {
    background: var(--border);
    color: var(--text);
  }
</style>
