<script lang="ts">
  // One async question card: the id, and AskUserQuestion's own dialog
  // (`QuestionForm.svelte`, shared with the Board's question cards).
  import type { QCard } from "../ipc";
  import { answerCard, dismissCard, draftKey } from "../questions";
  import QuestionForm from "./QuestionForm.svelte";

  let { handle, card }: { handle: number; card: QCard } = $props();
</script>

<div class="card">
  <div class="top">
    <span class="qid">{card.qid}</span>
    {#if card.rev > 1}<span class="edited" title="Claude changed this question">edited</span>{/if}
  </div>
  <QuestionForm
    draftKey={draftKey(handle, card)}
    rev={card.rev}
    questions={card.questions}
    onanswer={(a) => answerCard(handle, card, a)}
    ondismiss={() => dismissCard(handle, card)}
  />
</div>

<style>
  .card {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.5rem 0.6rem;
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }
  .top {
    display: flex;
    gap: 0.4rem;
    align-items: center;
    font-size: 0.7rem;
    color: var(--text-faint);
  }
  .qid {
    font-family: ui-monospace, monospace;
  }
  .edited {
    padding: 0 0.3rem;
    border-radius: 0.5rem;
    background: var(--border);
    color: var(--text-dim);
  }
</style>
