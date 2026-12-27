<script lang="ts">
  import { sideBySide, hunks, counts, joinBlocks } from "../textDiff";
  import type { SystemReplaceLastSent } from "../ipc";

  // System Text Replacements ▸ View diff: an agent's last system text, as it
  // sent it (left) and as it went on to the server (right), side by side like a
  // git diff. Changed lines with 3 lines of context; folded runs open on click,
  // or "Show whole message" opens them all. `whole` (View system prompt) starts
  // that way. When both sides are the same there is one column.
  let {
    agent,
    what,
    sent,
    whole,
    onclose,
  }: {
    agent: string;
    /** Whose prompt this is, for the title. */
    what: string;
    sent: SystemReplaceLastSent;
    whole: boolean;
    onclose: () => void;
  } = $props();

  const rows = $derived(sideBySide(joinBlocks(sent.before), joinBlocks(sent.system)));
  const n = $derived(counts(rows));
  let open = $state(new Set<number>());
  // svelte-ignore state_referenced_locally
  let all = $state(whole);
  const same = $derived(sent.before.length > 0 && n.removed === 0 && n.added === 0);
  const items = $derived(hunks(rows, 3, open, all));

  // Copy: the whole message of one side. Same two paths as App.svelte's
  // copyText — WKWebView has refused the async clipboard API before.
  let copied = $state<"before" | "after" | null>(null);
  let copyFailed = $state(false);
  async function copy(which: "before" | "after") {
    const text = joinBlocks(which === "before" ? sent.before : sent.system);
    copyFailed = false;
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {
        if (!document.execCommand("copy")) copyFailed = true;
      } catch {
        copyFailed = true;
      } finally {
        ta.remove();
      }
    }
    copied = which;
    setTimeout(() => {
      if (copied === which) copied = null;
    }, 1500);
  }

  const copyLabel = (which: "before" | "after") => (copied === which ? (copyFailed ? "Couldn't copy" : "Copied ✓") : "Copy");

  function expand(from: number) {
    const next = new Set(open);
    next.add(from);
    open = next;
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      // Only this popup: the settings dialog under it stays.
      e.preventDefault();
      e.stopImmediatePropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydowncapture={onKey} />

<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="System text diff"
    onclick={(e) => e.stopPropagation()}
    onkeydown={() => {}}
  >
    <div class="top">
      <div class="label">{what}{same ? "" : " · before → after the rules"}</div>
      <div class="end">
        {#if !same}
          <span class="stat"><span class="minus">−{n.removed}</span> <span class="plus">+{n.added}</span></span>
          <label class="tick">
            <input type="checkbox" bind:checked={all} />
            Show whole message
          </label>
        {/if}
        <button class="plain" onclick={onclose}>Close</button>
      </div>
    </div>
    {#if sent.before.length === 0}
      <div class="note">
        This request was captured by an older Mulpex background process, which kept only the text after the rules.
        Restart the agent after quitting Mulpex fully once to see a diff.
      </div>
    {:else if same}
      <div class="note">
        {whole ? "No saved rule changes it." : "No rule changed this request — the server got exactly what the agent sent."}
        {agent === "Claude" ? "Claude sends its tools, skills and environment separately; rules don't touch those." : ""}
      </div>
    {/if}
    {#if same}
      <div class="heads one">
        <div>
          {joinBlocks(sent.before).length.toLocaleString()} characters
          <button class="copy" title="Copy the whole message" onclick={() => copy("before")}>{copyLabel("before")}</button>
        </div>
      </div>
      <div class="diff">
        {#each rows as r, i (i)}
          <div class="row one">
            <span class="no">{r.left?.no ?? ""}</span>
            <span class="cell" dir="auto">{r.left?.segs.map((s) => s.t).join("") ?? ""}</span>
          </div>
        {/each}
      </div>
    {:else}
    <div class="heads">
      <div>
        Sent by {agent}
        {#if sent.before.length > 0}
          <button class="copy" title="Copy the whole message as {agent} sent it" onclick={() => copy("before")}
            >{copyLabel("before")}</button
          >
        {/if}
      </div>
      <div>
        Received by the server
        <button class="copy" title="Copy the whole message as the server received it" onclick={() => copy("after")}
          >{copyLabel("after")}</button
        >
      </div>
    </div>
    <div class="diff">
      {#each items as it, i (i)}
        {#if it.type === "gap"}
          <button class="gap" onclick={() => expand(it.from)}>
            ⋯ {it.to - it.from} unchanged line{it.to - it.from === 1 ? "" : "s"} — click to show
          </button>
        {:else}
          {@const r = it.row}
          <div class="row">
            <span class="no">{r.left?.no ?? ""}</span>
            <span class="cell" class:del={r.kind === "chg" && r.left} class:blank={!r.left} dir="auto"
              >{#if r.left}{#each r.left.segs as s, si (si)}{#if s.ch && r.kind === "chg" && r.right}<mark
                      class="mdel">{s.t}</mark
                    >{:else}{s.t}{/if}{/each}{/if}</span
            >
            <span class="no">{r.right?.no ?? ""}</span>
            <span class="cell" class:ins={r.kind === "chg" && r.right} class:blank={!r.right} dir="auto"
              >{#if r.right}{#each r.right.segs as s, si (si)}{#if s.ch && r.kind === "chg" && r.left}<mark
                      class="mins">{s.t}</mark
                    >{:else}{s.t}{/if}{/each}{/if}</span
            >
          </div>
        {/if}
      {/each}
    </div>
    {/if}
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.55);
    display: grid;
    place-items: center;
    z-index: 10;
  }
  .sheet {
    width: min(120rem, 96vw);
    height: 90vh;
    display: flex;
    flex-direction: column;
    padding: 0.8rem 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
  }
  .top {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 1rem;
    margin-bottom: 0.5rem;
  }
  .label {
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .end {
    display: flex;
    align-items: center;
    gap: 0.9rem;
  }
  .stat {
    font-family: ui-monospace, monospace;
    font-size: 0.82rem;
  }
  .minus {
    color: #f85149;
  }
  .plus {
    color: #3fb950;
  }
  .tick {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    font-size: 0.82rem;
    cursor: pointer;
  }
  .note {
    margin-bottom: 0.5rem;
    color: var(--text-faint);
    font-size: 0.8rem;
  }
  .heads {
    display: grid;
    grid-template-columns: 1fr 1fr;
    color: var(--text-faint);
    font-size: 0.75rem;
    padding: 0 0 0.3rem 3.2rem;
  }
  .heads > div {
    display: flex;
    align-items: center;
    gap: 0.5rem;
  }
  .copy {
    padding: 0.05rem 0.5rem;
    background: var(--bg);
    color: var(--text-faint);
    border: 1px solid var(--border);
    border-radius: 5px;
    font: inherit;
    font-size: 0.72rem;
    cursor: pointer;
  }
  .copy:hover {
    color: var(--text);
    border-color: var(--border-focus);
  }
  .diff {
    flex: 1;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    font-family: ui-monospace, monospace;
    font-size: 0.76rem;
    line-height: 1.45;
  }
  .row {
    display: grid;
    grid-template-columns: 3rem 1fr 3rem 1fr;
  }
  .row.one {
    grid-template-columns: 3.4rem 1fr;
  }
  .heads.one {
    grid-template-columns: 1fr;
    padding-left: 0;
  }
  .no {
    padding: 0 0.4rem;
    text-align: right;
    color: var(--text-faint);
    user-select: none;
    border-right: 1px solid var(--border);
  }
  .cell {
    padding: 0 0.6rem;
    white-space: pre-wrap;
    word-break: break-word;
    unicode-bidi: plaintext;
    min-width: 0;
  }
  .cell.del {
    background: rgba(248, 81, 73, 0.13);
  }
  .cell.ins {
    background: rgba(63, 185, 80, 0.13);
  }
  .cell.blank {
    background: repeating-linear-gradient(45deg, transparent 0 6px, rgba(127, 127, 127, 0.07) 6px 12px);
  }
  mark {
    color: inherit;
    border-radius: 2px;
  }
  .mdel {
    background: rgba(248, 81, 73, 0.45);
  }
  .mins {
    background: rgba(63, 185, 80, 0.45);
  }
  .gap {
    display: block;
    width: 100%;
    padding: 0.15rem 0;
    text-align: center;
    background: rgba(56, 139, 253, 0.1);
    color: var(--text-faint);
    border: none;
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    font: inherit;
    cursor: pointer;
  }
  .gap:hover {
    color: var(--text);
  }
  button.plain {
    padding: 0.3rem 0.8rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    cursor: pointer;
  }
</style>
