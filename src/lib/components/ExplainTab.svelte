<script module lang="ts">
  /** Unsent drafts per instance, so switching instances doesn't mix them. Kept
   *  out of the component: a project on another tab unmounts it. */
  const drafts: Record<string, string> = $state({});
</script>

<script lang="ts">
  import { tick } from "svelte";
  import { explains, explainQuotes, removeQuote, explainKey, closeExplain, askExplain, isStreaming, explainFocus, splitAnswer, editTurn, sendToClaude } from "../explain";
  import ExplainQuote from "./ExplainQuote.svelte";
  import { terminals } from "../terminals";
  import { renderMarkdown } from "../markdown";
  import { activeProjectHandle, activeId, isEmptyRole, sessions } from "../stores";
  import { addr } from "../agents";
  import { IS_LINUX } from "../platform";

  // The side panel's Explain tab (⌘⇧E): a side chat about the active claude's
  // conversation, like /btw but answered in simple Hebrew. The first question
  // forks the conversation; the rest are follow-ups. Clear discards the thread
  // (and its fork); switching tabs or instances keeps it.
  const handle = $derived($activeProjectHandle);
  const id = $derived($activeId);
  const kind = $derived(id != null ? $sessions.find((s) => s.id === id && !isEmptyRole(s))?.kind : undefined);
  const who = $derived(id != null ? addr(kind, id) : "");
  const canAsk = $derived(id != null && kind != null && kind !== "shell");

  const ex = $derived(handle != null && id != null ? $explains.get(explainKey(handle, id)) : undefined);
  const busy = $derived(ex ? isStreaming(ex) : false);

  const dkey = $derived(handle != null && id != null ? explainKey(handle, id) : "");
  const quotes = $derived($explainQuotes.get(dkey) ?? []);
  const canSend = $derived(!busy && (quotes.length > 0 || !!(drafts[dkey] ?? "").trim()));
  let bodyEl: HTMLDivElement | undefined = $state();
  let boxEl: HTMLTextAreaElement | undefined = $state();
  let quotesEl: HTMLDivElement | undefined = $state();

  // A new quote lands at the bottom of the waiting ones; keep it in view.
  $effect(() => {
    void quotes.length;
    if (quotesEl) quotesEl.scrollTop = quotesEl.scrollHeight;
  });

  // ⌘⇧E: focus the box. A click on the tab leaves focus where it was.
  $effect(() => {
    if (!$explainFocus || !boxEl) return;
    explainFocus.set(false);
    tick().then(() => boxEl?.focus());
  });

  // Follow the answer down while it streams — unless the user scrolled up to
  // read something earlier.
  let pinned = true;
  function onscroll() {
    if (bodyEl) pinned = bodyEl.scrollHeight - bodyEl.scrollTop - bodyEl.clientHeight < 40;
  }
  $effect(() => {
    void ex?.turns.at(-1)?.text;
    if (pinned) tick().then(() => bodyEl?.scrollTo({ top: bodyEl.scrollHeight }));
  });

  function ask() {
    const q = drafts[dkey] ?? "";
    if (!canSend || handle == null || id == null) return;
    askExplain(handle, id, q);
    drafts[dkey] = "";
    pinned = true;
  }

  // Enter sends, Shift+Enter is a new line; not while an IME is composing.
  function onDraftKey(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      ask();
    }
  }

  /** The card's prompt: as the user edited it, else as drafted. */
  const cardText = (t: { edited?: string | null }, drafted: string) => t.edited ?? drafted;
  let sending: Record<string, boolean> = $state({});

  async function send(i: number, text: string) {
    if (handle == null || id == null) return;
    const k = `${dkey}:${i}`;
    if (sending[k]) return;
    sending[k] = true;
    try {
      await sendToClaude(handle, id, i, text);
    } finally {
      sending[k] = false;
    }
  }

  function clear() {
    if (handle != null && id != null) closeExplain(handle, id);
    terminals.refocus();
  }

  // Esc while focus is in the tab hands it back to the terminal; it discards
  // nothing (Clear does). In the terminal, Esc belongs to claude.
  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      terminals.refocus();
    }
  }
</script>

{#if canAsk}
  <!-- Esc here hands focus back to the terminal. -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div class="panel" role="region" tabindex="-1" {onkeydown} aria-label="Explain">
    <div class="bar">
      <span class="who">{who}</span>
      {#if ex}<button class="clear" title="Discard this chat" onclick={clear}>Clear</button>{/if}
    </div>
    <div class="body" dir="rtl" data-explain-chat bind:this={bodyEl} {onscroll}>
      {#if !ex}
        <div class="empty">שאל כל שאלה על השיחה של {who}.<br />התשובה תהיה בעברית פשוטה.<br /><br />אפשר לסמן טקסט וללחוץ <bdi dir="ltr">{IS_LINUX ? "Super+Shift+E" : "⌘⇧E"}</bdi> כדי לצטט אותו.</div>
      {:else}
        {#each ex.turns as t, i (i)}
          <div class="q">
            {#each t.quotes as qt (qt.uid)}<ExplainQuote text={qt.text} />{/each}
            {#if t.question}<div class="q-text" dir="auto">{t.question}</div>{/if}
          </div>
          {@const sp = splitAnswer(t.text, t.state === "streaming")}
          <!-- Sanitized in renderMarkdown. -->
          {#if sp.body}<div class="text">{@html renderMarkdown(sp.body)}</div>{/if}
          {#if sp.pending}
            <div class="wait">מכין הודעה ל־<bdi>{who}</bdi>…</div>
          {:else if sp.prompt}
            {@const text = cardText(t, sp.prompt)}
            {@const done = t.sent?.ok === true}
            <div class="card" class:done>
              <div class="card-head">{done ? "✓ נשלח ל־" : "הודעה ל־"}<bdi>{who}</bdi></div>
              <textarea
                class="card-text"
                dir="ltr"
                rows={Math.min(8, Math.max(2, Math.ceil(text.length / 48) + text.split("\n").length - 1))}
                readonly={done}
                value={text}
                oninput={(e) => editTurn(dkey, i, (x) => ({ ...x, edited: e.currentTarget.value, sent: null }))}
              ></textarea>
              {#if !done}
                <div class="card-foot">
                  {#if t.sent && !t.sent.ok}<span class="card-why" dir="auto">{t.sent.why}</span>{/if}
                  <button
                    class="send"
                    disabled={!text.trim() || sending[`${dkey}:${i}`]}
                    onclick={() => send(i, text)}
                    title="Type it into {who}'s prompt and submit">שלח ל־<bdi>{who}</bdi></button
                  >
                </div>
              {/if}
            </div>
          {/if}
          {#if t.state === "streaming" && !t.text}
            <div class="wait">{i === 0 ? "קורא את השיחה…" : "חושב…"}</div>
          {/if}
          {#if t.state === "error"}
            <div class="err" dir="auto">{t.error}</div>
          {/if}
        {/each}
      {/if}
    </div>
    {#if quotes.length}
      <!-- A click here (expanding a quote, ✕) hands typing back to the box. -->
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
      <div class="quotes" dir="rtl" bind:this={quotesEl} onclick={() => getSelection()?.isCollapsed !== false && boxEl?.focus()}>
        {#each quotes as qt (qt.uid)}<ExplainQuote text={qt.text} onremove={() => removeQuote(dkey, qt.uid)} />{/each}
      </div>
    {/if}
    <div class="ask" class:quoted={quotes.length > 0}>
      <textarea
        dir={drafts[dkey] ? "auto" : "rtl"}
        rows="2"
        placeholder={quotes.length ? "שאלה על הציטוט, או Enter להסבר…" : ex ? "שאלה נוספת…" : "מה תרצה לדעת?"}
        bind:this={boxEl}
        value={drafts[dkey] ?? ""}
        oninput={(e) => (drafts[dkey] = e.currentTarget.value)}
        onkeydown={onDraftKey}
      ></textarea>
      <button class="send" disabled={!canSend} onclick={ask} title="Ask (Enter)">שאל</button>
    </div>
  </div>
{:else}
  <div class="empty">
    {#if id == null}
      No instance selected.
    {:else}
      Explain works on claudes and codexes only.
    {/if}
  </div>
{/if}

<style>
  .panel {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    outline: none;
  }
  .bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 1.9rem;
    padding: 0.2rem 0.6rem 0.2rem 0.9rem;
    border-bottom: 1px solid var(--border);
  }
  .who {
    font-size: 0.75rem;
    color: var(--text-faint);
  }
  .clear {
    border: none;
    background: none;
    color: var(--text-dim);
    font-size: 0.75rem;
    padding: 0.1rem 0.35rem;
    border-radius: 4px;
  }
  .clear:hover {
    background: var(--border);
    color: var(--text);
  }
  .empty {
    padding: 1.2rem 0.9rem;
    text-align: center;
    color: var(--text-faint);
    font-size: 0.85rem;
    line-height: 1.5;
  }
  .body {
    flex: 1;
    overflow-y: auto;
    padding: 0.8rem 0.9rem 1rem;
    font-size: 0.92rem;
    line-height: 1.6;
  }
  .text {
    overflow-wrap: anywhere;
  }
  /* Hard RTL on the body, not `auto`: a line that opens with an English term
     ("**CRDT**: …") must still read right-to-left. Inline code is isolated so an
     English snippet keeps its own order without reordering the Hebrew around it. */
  .text :global(p) {
    margin: 0 0 0.7rem;
  }
  .text :global(ul),
  .text :global(ol) {
    margin: 0 0 0.7rem;
    padding-inline-start: 1.3rem;
  }
  .text :global(li) {
    margin-bottom: 0.3rem;
  }
  .text :global(h1),
  .text :global(h2),
  .text :global(h3),
  .text :global(h4) {
    margin: 0.9rem 0 0.4rem;
    font-size: 0.98rem;
  }
  .text :global(strong) {
    color: var(--label);
  }
  .text :global(code) {
    direction: ltr;
    unicode-bidi: isolate;
    padding: 0.05rem 0.3rem;
    border-radius: 3px;
    background: var(--bg);
    font-size: 0.84em;
  }
  .text :global(pre) {
    direction: ltr;
    overflow-x: auto;
    padding: 0.5rem 0.6rem;
    border-radius: 4px;
    background: var(--bg);
  }
  .text :global(pre code) {
    padding: 0;
    background: none;
  }
  .text :global(blockquote) {
    margin: 0 0 0.7rem;
    padding-inline-start: 0.6rem;
    border-inline-start: 2px solid var(--border);
    color: var(--text-dim);
  }
  .q {
    margin: 0.4rem 0 0.7rem;
    padding: 0.35rem 0.6rem;
    border-radius: 6px;
    background: var(--bg);
    color: var(--accent);
    font-size: 0.88rem;
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }
  .q-text {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .quotes {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 0.45rem;
    max-height: 35%;
    overflow-y: auto;
    padding: 0.55rem 0.7rem 0;
    border-top: 1px solid var(--border);
  }
  .ask.quoted {
    border-top: none;
  }
  .ask {
    display: flex;
    gap: 0.4rem;
    align-items: flex-end;
    padding: 0.55rem 0.7rem;
    border-top: 1px solid var(--border);
  }
  textarea {
    flex: 1;
    resize: none;
    padding: 0.4rem 0.5rem;
    border: 1px solid var(--border);
    border-radius: 5px;
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: 0.88rem;
  }
  textarea:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  .send {
    padding: 0.4rem 0.8rem;
    border: 1px solid var(--accent);
    border-radius: 5px;
    background: none;
    color: var(--text);
    font-size: 0.85rem;
  }
  .send:disabled {
    opacity: 0.4;
    border-color: var(--border);
  }
  .send:not(:disabled):hover {
    background: var(--border);
  }
  .card {
    margin: 0.2rem 0 0.9rem;
    padding: 0.5rem 0.6rem;
    border: 1px solid var(--accent);
    border-radius: 6px;
    background: var(--bg);
  }
  .card.done {
    border-color: var(--border);
    opacity: 0.75;
  }
  .card-head {
    margin-bottom: 0.35rem;
    color: var(--accent);
    font-size: 0.8rem;
  }
  .card.done .card-head {
    color: var(--text-dim);
  }
  .card-text {
    display: block;
    box-sizing: border-box;
    width: 100%;
    text-align: left;
    font-size: 0.84rem;
    line-height: 1.45;
  }
  .card-foot {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    justify-content: flex-start;
    margin-top: 0.4rem;
  }
  .card-why {
    flex: 1;
    color: var(--warn, #e0a34a);
    font-size: 0.78rem;
    overflow-wrap: anywhere;
  }
  .wait {
    color: var(--dot-working);
    font-size: 0.85rem;
  }
  .err {
    margin-top: 0.5rem;
    color: var(--warn, #e0a34a);
    font-size: 0.82rem;
    overflow-wrap: anywhere;
  }
</style>
