// A project's row list never holds one id twice. Every list drawn from it is a
// keyed `{#each}`, and Svelte throws on a repeated key in the middle of a page
// update; the parts of the page it had not reached then stay frozen for good —
// new panes black, the bottom bar on an old row (docs/frontend.md "One bad
// render freezes the page").

interface Row {
  id: number;
}

/** `rows` with each id once: at its first place, holding its last value. */
export function uniqueRows<T extends Row>(rows: T[]): T[] {
  const byId = new Map(rows.map((r) => [r.id, r]));
  return byId.size === rows.length ? rows : [...byId.values()];
}

/** `rows` with `row` in place of the one with its id, or added at the end. */
export function withRow<T extends Row>(rows: T[], row: T): T[] {
  return uniqueRows([...rows, row]);
}
