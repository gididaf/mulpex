<script module lang="ts">
  // AskUserQuestion's own dialog on a Board card, phone-sized: the same rules
  // as the desktop's `src/lib/components/QuestionForm.svelte` — radio or
  // checkboxes, a "Type something." row, a preview under the options, notes,
  // one Submit. The answer goes to the claude at once (`board.rs` `answer`).
  export type QOption = { label: string; description?: string; preview?: string };
  export type QItem = { question: string; header?: string; multiSelect?: boolean; options: QOption[] };
  export type QAnswer = { picks: string[]; other?: string; notes?: string };

  type Draft = { picks: string[]; otherOn: boolean; other: string; notes: string; shown: string | null };
  /** Half-done answers by card and version, for the app's run. */
  const drafts = new Map<string, Draft[]>();
  const blank = (): Draft => ({ picks: [], otherOn: false, other: "", notes: "", shown: null });
</script>

<script lang="ts">
  import { renderRich } from "./richmd";

  let {
    draftKey,
    questions,
    onanswer,
    ondismiss,
  }: {
    /** Card and version: a new version starts a new draft. */
    draftKey: string;
    questions: QItem[];
    onanswer: (answers: QAnswer[]) => Promise<boolean>;
    ondismiss: () => Promise<void>;
  } = $props();

  let qs: Draft[] = $state([]);
  let lastKey = "";
  $effect.pre(() => {
    if (draftKey !== lastKey) {
      lastKey = draftKey;
      qs = (drafts.get(draftKey) ?? questions.map(blank)).map((d) => ({ ...d, picks: [...d.picks] }));
    }
  });
  $effect(() => {
    drafts.set(draftKey, $state.snapshot(qs) as Draft[]);
  });

  let busy = $state(false);
  const answered = (i: number) => {
    const d = qs[i];
    return !!d && (d.picks.length > 0 || (d.otherOn && d.other.trim() !== ""));
  };
  const ready = $derived(questions.every((_, i) => answered(i)));

  // A single-answer question takes ONE option or the typed answer; a
  // multi-answer one takes any options and/or it.
  function pick(i: number, label: string) {
    const d = qs[i];
    d.shown = label;
    if (questions[i].multiSelect) {
      d.picks = d.picks.includes(label) ? d.picks.filter((p) => p !== label) : [...d.picks, label];
    } else {
      d.picks = [label];
      d.otherOn = false;
      d.other = "";
    }
  }
  function typed(i: number, text: string) {
    const d = qs[i];
    d.other = text;
    d.otherOn = text.trim() !== "";
    if (d.otherOn && !questions[i].multiSelect) d.picks = [];
  }

  async function submit() {
    if (!ready || busy) return;
    busy = true;
    const answers = qs.map((d) => ({
      picks: d.picks,
      other: d.otherOn ? d.other : undefined,
      notes: d.notes.trim() || undefined,
    }));
    // Read before the await: the card (and the screen holding it) can be
    // gone by the time the answer comes back, and then so are its props.
    const key = draftKey;
    if (await onanswer(answers)) drafts.delete(key);
    busy = false;
  }
  async function dismiss() {
    const key = draftKey;
    busy = true;
    await ondismiss();
    drafts.delete(key);
    busy = false;
  }

  const previewOf = (i: number) => {
    const q = questions[i];
    const d = qs[i];
    const label = d?.shown ?? d?.picks[0] ?? q.options[0]?.label;
    return q.options.find((o) => o.label === label)?.preview ?? "";
  };
</script>

<div class="qform">
  {#each questions as q, i (i)}
    {@const d = qs[i]}
    {#if d}
      <section class="q">
        {#if q.header}<div class="hdr" dir="auto">{q.header}</div>{/if}
        <!-- Sanitized in renderRich. -->
        <div class="text md">{@html renderRich(q.question)}</div>
        {#each q.options as o (o.label)}
          <label class="opt" class:on={d.picks.includes(o.label)}>
            <input type={q.multiSelect ? "checkbox" : "radio"} name="{draftKey}-{i}" checked={d.picks.includes(o.label)} onchange={() => pick(i, o.label)} />
            <span class="lbl">
              <span class="l" dir="auto">{o.label}</span>
              {#if o.description}<span class="desc" dir="auto">{o.description}</span>{/if}
            </span>
          </label>
        {/each}
        <div class="opt custom" class:on={d.otherOn}>
          <input
            type={q.multiSelect ? "checkbox" : "radio"}
            name="{draftKey}-{i}"
            checked={d.otherOn}
            aria-label="Type something"
            onclick={(e) => {
              e.preventDefault();
              if (q.multiSelect && d.otherOn) {
                d.otherOn = false;
                d.other = "";
              }
            }}
          />
          <input class="other" dir="auto" placeholder="Type something." value={d.other} oninput={(e) => typed(i, (e.currentTarget as HTMLInputElement).value)} />
        </div>
        {#if q.options.some((o) => o.preview)}
          <pre class="preview" dir="auto">{previewOf(i)}</pre>
        {/if}
        <input class="notes" dir="auto" placeholder="Notes (optional)" bind:value={d.notes} />
      </section>
    {/if}
  {/each}
  <div class="actions">
    <button class="dismiss" disabled={busy} onclick={dismiss}>Dismiss</button>
    <button class="submit" disabled={!ready || busy} onclick={submit}>Submit</button>
  </div>
</div>

<style>
  .qform {
    display: flex;
    flex-direction: column;
    gap: 0.8rem;
    margin: 0.6rem 0;
    padding: 0.7rem;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg);
  }
  .q {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }
  .hdr {
    font-size: 0.7rem;
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--accent);
    unicode-bidi: plaintext;
  }
  .text {
    font-size: 0.95rem;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .text :global(p) {
    margin: 0 0 0.4rem;
    unicode-bidi: plaintext;
  }
  .opt {
    display: flex;
    gap: 0.55rem;
    align-items: flex-start;
    padding: 0.5rem 0.55rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    font-size: 0.92rem;
  }
  .opt.on {
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 16%, transparent);
  }
  .opt input[type="radio"],
  .opt input[type="checkbox"] {
    margin-top: 0.2rem;
    width: 1.05rem;
    height: 1.05rem;
    flex: none;
  }
  .lbl {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .l,
  .desc {
    unicode-bidi: plaintext;
  }
  .desc {
    color: var(--label);
    font-size: 0.8rem;
  }
  .opt.custom {
    align-items: center;
  }
  .opt.custom input[type="radio"],
  .opt.custom input[type="checkbox"] {
    margin-top: 0;
  }
  .other,
  .notes {
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    background: var(--bg-elev);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.45rem 0.5rem;
    font: inherit;
    font-size: 16px; /* under 16px iOS zooms the page on focus */
    unicode-bidi: plaintext;
  }
  .preview {
    margin: 0;
    padding: 0.5rem;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--bg-elev);
    font-size: 0.75rem;
    overflow: auto;
    max-height: 16rem;
    white-space: pre;
    unicode-bidi: plaintext;
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
  }
  .actions button {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 0.45rem 1rem;
    font: inherit;
    font-size: 0.9rem;
    background: none;
    color: var(--label);
  }
  .actions .submit {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--bg);
    font-weight: 600;
  }
  .actions button:disabled {
    opacity: 0.45;
  }
</style>
