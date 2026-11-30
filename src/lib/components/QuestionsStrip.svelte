<script lang="ts">
  // The open async questions, as a strip on top of the Board tab (2026-11-30;
  // they had their own tab, and the user kept switching between the two). Shown
  // only while some question is open. One line per question; a click expands
  // that one into the full card in place — one at a time — and ⌘⇧A or a new
  // question from the focused claude expands it from outside (`showQuestion`).
  // At most about half the window tall: the columns always stay in view.
  import { activeProjectHandle, activeId, sessions } from "../stores";
  import { questions, expandedQuestion, qKey, ordered } from "../questions";
  import { addr } from "../agents";
  import QuestionCard from "./QuestionCard.svelte";
  import type { QCard } from "../ipc";

  const h = $derived($activeProjectHandle);
  const list = $derived(h != null ? ordered($questions.get(h) ?? [], $activeId ?? null) : []);

  // ▾ folds the strip to its header line. Per viewer, like the panel's width.
  const FOLD_KEY = "mulpex.questionsFolded";
  let folded = $state(
    (() => {
      try {
        return localStorage.getItem(FOLD_KEY) === "1";
      } catch {
        return false;
      }
    })(),
  );
  function toggleFold() {
    folded = !folded;
    if (folded) expandedQuestion.set(null);
    try {
      localStorage.setItem(FOLD_KEY, folded ? "1" : "0");
    } catch {
      /* not remembered */
    }
  }
  // Something asked to show a question: unfold so it can be seen.
  $effect(() => {
    if ($expandedQuestion) folded = false;
  });

  function who(id: number): string {
    const s = $sessions.find((x) => x.id === id);
    return addr(s?.kind, id);
  }

  /** The line's text: the question's header, else its first line without
   *  Markdown marks. */
  function summary(c: QCard): string {
    const q = c.questions[0];
    if (!q) return "";
    const first = q.question.split("\n").find((l) => l.trim()) ?? "";
    const plain = first.replace(/[*_`#>]/g, "").trim();
    return q.header ? `${q.header} — ${plain}` : plain;
  }

  function toggle(c: QCard) {
    expandedQuestion.update((k) => (k === qKey(c) ? null : qKey(c)));
  }
</script>

{#if h != null && list.length}
  <section class="strip" class:folded aria-label="Questions">
    <button class="head" onclick={toggleFold} title={folded ? "Show the questions" : "Fold to this line"}>
      <span class="mark">?</span>
      <span class="title">{list.length} question{list.length === 1 ? "" : "s"}</span>
      <span class="chev">{folded ? "▸" : "▾"}</span>
    </button>
    {#if !folded}
      <div class="items">
        {#each list as c (qKey(c))}
          {@const open = $expandedQuestion === qKey(c)}
          <div class="item" class:open>
            <button class="line" class:mine={c.instance === $activeId} onclick={() => toggle(c)} aria-expanded={open}>
              <span class="dot"></span>
              <span class="qid">{c.qid}</span>
              <span class="who">{who(c.instance)}</span>
              <span class="sum" dir="auto">{summary(c)}</span>
            </button>
            {#if open}
              <div class="card"><QuestionCard handle={h} card={c} /></div>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .strip {
    flex: none;
    display: flex;
    flex-direction: column;
    /* The columns always stay in view. */
    max-height: 45vh;
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--accent) 5%, transparent);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    padding: 0.35rem 0.6rem;
    border: none;
    background: none;
    color: var(--text-dim);
    font-size: 0.7rem;
    font-weight: 700;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    text-align: start;
    cursor: pointer;
  }
  .head:hover {
    color: var(--text);
  }
  .mark {
    display: inline-grid;
    place-items: center;
    width: 1rem;
    height: 1rem;
    border-radius: 50%;
    background: var(--accent);
    color: var(--bg);
    font-size: 0.65rem;
  }
  .title {
    flex: 1;
  }
  .items {
    min-height: 0;
    overflow-y: auto;
    padding: 0 0.4rem 0.4rem;
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    width: 100%;
    min-width: 0;
    padding: 0.3rem 0.4rem;
    border: none;
    border-radius: 4px;
    background: none;
    color: var(--text);
    font-size: 0.8rem;
    text-align: start;
    cursor: pointer;
  }
  .line:hover,
  .item.open .line {
    background: var(--bg-elev);
  }
  .dot {
    flex: none;
    width: 0.45rem;
    height: 0.45rem;
    border-radius: 50%;
    background: var(--accent);
  }
  .qid {
    flex: none;
    font-family: ui-monospace, monospace;
    font-size: 0.7rem;
    color: var(--text-faint);
  }
  .who {
    flex: none;
    font-size: 0.72rem;
    color: var(--text-dim);
  }
  .line.mine .who {
    color: var(--text);
    font-weight: 600;
  }
  .sum {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    unicode-bidi: plaintext;
  }
  .card {
    padding: 0.3rem 0 0.4rem;
  }
</style>
