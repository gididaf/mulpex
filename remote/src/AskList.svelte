<script module lang="ts">
  import type { QItem } from "./QForm.svelte";

  /** One open async question card (AskUserQuestion with
   *  `metadata.source: "async"`), as the host's view carries it on its row. */
  export type Ask = { qid: string; rev: number; questions: QItem[] };
  /** A card and the claude that asked it. */
  export type AskRow = { id: number; who: string; ask: Ask };

  /** Folded or not, remembered per place ("chat", "board") for the app's run. */
  const folds = new Map<string, boolean>();
</script>

<script lang="ts">
  // The open async questions, as the desktop's questions strip: one line per
  // card, one card expanded at a time, answered or dismissed in place. The
  // answer goes to the claude as a hub message (`Core::question_answer`).
  import QForm, { type QAnswer } from "./QForm.svelte";

  type Reply = { ok: boolean; why: string | null };

  let {
    place,
    handle,
    asks,
    req,
    max = "45vh",
  }: {
    /** Where it is drawn, for remembering the fold. */
    place: string;
    handle: number;
    asks: AskRow[];
    req: (msg: Record<string, unknown>) => Promise<Reply>;
    /** How tall the open list may get before it scrolls. */
    max?: string;
  } = $props();

  // svelte-ignore state_referenced_locally
  let folded = $state(folds.get(place) ?? false);
  $effect(() => {
    folds.set(place, folded);
  });

  /** The expanded card ("id:qid"); the first one until the user picks, and
   *  "none" once they folded the one that was open. */
  let open = $state<string | null>(null);
  const key = (a: AskRow) => `${a.id}:${a.ask.qid}`;
  const expanded = $derived(
    open === "none" ? null : asks.some((a) => key(a) === open) ? open : asks[0] ? key(asks[0]) : null,
  );

  let errors = $state<Record<string, string>>({});

  async function answer(a: AskRow, answers: QAnswer[]): Promise<boolean> {
    const r = await req({ t: "question-answer", handle, id: a.id, qid: a.ask.qid, rev: a.ask.rev, answers });
    if (!r.ok) errors[key(a)] = r.why ?? "Couldn't send the answer";
    else delete errors[key(a)];
    return r.ok;
  }

  async function dismiss(a: AskRow) {
    const r = await req({ t: "question-dismiss", handle, id: a.id, qid: a.ask.qid });
    if (!r.ok) errors[key(a)] = r.why ?? "Couldn't dismiss it";
  }

  /** The line's text: the first question's header, else its first line. */
  function headline(a: Ask): string {
    const q = a.questions[0];
    return (q?.header || q?.question || "").split("\n")[0];
  }
</script>

{#if asks.length}
  <section class="asks">
    <button class="bar" onclick={() => (folded = !folded)} aria-expanded={!folded}>
      <span class="mark">?</span>
      {asks.length} open question{asks.length === 1 ? "" : "s"}
      <span class="fold">{folded ? "▸" : "▾"}</span>
    </button>
    {#if !folded}
      <div class="list" style="max-height: {max}">
        {#each asks as a (key(a))}
          {@const k = key(a)}
          <div class="card" class:open={expanded === k}>
            <button class="line" onclick={() => (open = expanded === k ? "none" : k)}>
              <span class="qid">{a.ask.qid}</span>
              <span class="who">{a.who}</span>
              <span class="head" dir="auto">{headline(a.ask)}</span>
            </button>
            {#if expanded === k}
              {#if errors[k]}<div class="err" dir="auto">{errors[k]}</div>{/if}
              <QForm
                draftKey="ask:{handle}:{k}:{a.ask.rev}"
                questions={a.ask.questions}
                onanswer={(answers) => answer(a, answers)}
                ondismiss={() => dismiss(a)}
              />
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .asks {
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    background: var(--bg-elev);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 0.45rem;
    width: 100%;
    padding: 0.55rem 0.9rem;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-weight: 600;
    text-align: start;
  }
  .mark {
    display: inline-grid;
    place-items: center;
    width: 1.3rem;
    height: 1.3rem;
    border-radius: 50%;
    background: var(--red);
    color: var(--on-red);
    font-size: 0.8rem;
  }
  .fold {
    margin-inline-start: auto;
    color: var(--label);
  }
  .list {
    overflow-y: auto;
    padding: 0 0.6rem 0.6rem;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg);
    margin-top: 0.45rem;
  }
  .card.open {
    border-color: var(--red);
  }
  .line {
    display: flex;
    align-items: baseline;
    gap: 0.45rem;
    width: 100%;
    padding: 0.55rem 0.7rem;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    text-align: start;
  }
  .qid {
    font-weight: 600;
    color: var(--red);
  }
  .who {
    color: var(--label);
    font-size: 0.85rem;
    white-space: nowrap;
  }
  .head {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .card :global(.qform) {
    padding: 0 0.7rem 0.7rem;
  }
  .err {
    margin: 0 0.7rem 0.4rem;
    color: var(--red);
    font-size: 0.85rem;
  }
</style>
