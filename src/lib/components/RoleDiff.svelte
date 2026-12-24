<script lang="ts">
  // One changed file of a role, as a unified diff: the panel is too narrow for
  // the side-by-side one (SystemReplaceDiff). Plain text only, never HTML.
  import { sideBySide, hunks, counts, type Row, type Seg } from "../textDiff";

  let { before, after }: { before: string | null; after: string | null } = $props();

  type Line = { k: "eq" | "del" | "ins"; segs: Seg[] } | { k: "gap"; from: number; n: number };

  // A new or deleted file is all added / all removed, not a change of one empty line.
  const rows = $derived.by((): Row[] => {
    if (before != null && after != null) return sideBySide(before, after);
    const side = (t: string) => t.replace(/\n$/, "").split("\n").map((l, i) => ({ no: i + 1, segs: [{ t: l, ch: true }] }));
    if (after != null) return side(after).map((right) => ({ kind: "chg", left: null, right }));
    return side(before ?? "").map((left) => ({ kind: "chg", left, right: null }));
  });
  const n = $derived(counts(rows));
  let open = $state(new Set<number>());

  const lines = $derived.by((): Line[] => {
    const out: Line[] = [];
    // git's order: a block's removed lines, then the ones that replaced them.
    let ins: Line[] = [];
    const flush = () => {
      out.push(...ins);
      ins = [];
    };
    for (const it of hunks(rows, 2, open)) {
      if (it.type === "gap") {
        flush();
        out.push({ k: "gap", from: it.from, n: it.to - it.from });
      } else if (it.row.kind === "eq") {
        flush();
        out.push({ k: "eq", segs: it.row.left?.segs ?? [] });
      } else {
        const { left, right } = it.row;
        const paired = left && right;
        // Marks show what changed inside a line; a whole new line needs none.
        const segs = (x: Seg[]) => (paired ? x : x.map((s) => ({ ...s, ch: false })));
        if (left) out.push({ k: "del", segs: segs(left.segs) });
        if (right) ins.push({ k: "ins", segs: segs(right.segs) });
      }
    }
    flush();
    return out;
  });
</script>

<div class="stat"><span class="minus">−{n.removed}</span> <span class="plus">+{n.added}</span></div>
<div class="diff">
  {#each lines as l, i (i)}
    {#if l.k === "gap"}
      <button class="gap" onclick={() => (open = new Set(open).add(l.from))}>⋯ {l.n} unchanged line{l.n === 1 ? "" : "s"}</button>
    {:else}
      <div class="line {l.k}" dir="auto">{#each l.segs as s, si (si)}{#if s.ch && l.k !== "eq"}<mark>{s.t}</mark>{:else}{s.t}{/if}{/each}</div>
    {/if}
  {/each}
</div>

<style>
  .stat {
    font-family: ui-monospace, monospace;
    font-size: 0.75rem;
    margin-bottom: 0.2rem;
  }
  .minus {
    color: #f85149;
  }
  .plus {
    color: #3fb950;
  }
  .diff {
    max-height: 26rem;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    font-family: ui-monospace, monospace;
    font-size: 0.74rem;
    line-height: 1.45;
  }
  .line {
    min-height: 1.45em;
    padding: 0 0.5rem;
    border-inline-start: 3px solid transparent;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }
  .line.eq {
    color: var(--text-dim);
  }
  .line.del {
    background: rgba(248, 81, 73, 0.13);
    border-color: #f85149;
  }
  .line.ins {
    background: rgba(63, 185, 80, 0.13);
    border-color: #3fb950;
  }
  mark {
    color: inherit;
    border-radius: 2px;
    background: rgba(248, 81, 73, 0.45);
  }
  .ins mark {
    background: rgba(63, 185, 80, 0.45);
  }
  .gap {
    display: block;
    width: 100%;
    padding: 0.1rem 0;
    background: rgba(56, 139, 253, 0.1);
    color: var(--text-faint);
    border: none;
    font: inherit;
  }
  .gap:hover {
    color: var(--text);
  }
</style>
