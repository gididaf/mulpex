// System Text Replacements' diff view (SystemReplaceDiff.svelte): a side-by-side,
// git-style diff of an agent's system text before and after the rules — lines
// first, then the changed words inside each changed line. No dependency: the
// texts are a few thousand lines at most, and a rule that touches every line
// (OLD = " ") must not freeze the window, so the quadratic part is capped.

export type Seg = { t: string; ch: boolean };
export type Side = { no: number; segs: Seg[] } | null;
export type Row = { kind: "eq" | "chg"; left: Side; right: Side };
export type Item = { type: "row"; row: Row } | { type: "gap"; from: number; to: number };

type Op = { k: "eq" | "del" | "ins"; a: number; b: number };

/** Beyond this many LCS cells a changed region is shown as all-removed /
 *  all-added (paired row by row), instead of searching for an alignment. */
const MAX_CELLS = 4_000_000;
const MAX_WORD_CELLS = 250_000;

/** Longest-common-subsequence alignment of two sequences, as ops. Common
 *  prefix and suffix are trimmed first, so a few changed lines in a long text
 *  cost almost nothing. */
function align<T>(a: T[], b: T[], max: number): Op[] {
  let p = 0;
  while (p < a.length && p < b.length && a[p] === b[p]) p++;
  let s = 0;
  while (s < a.length - p && s < b.length - p && a[a.length - 1 - s] === b[b.length - 1 - s]) s++;
  const ops: Op[] = [];
  for (let i = 0; i < p; i++) ops.push({ k: "eq", a: i, b: i });
  const n = a.length - p - s;
  const m = b.length - p - s;
  if (n * m > max) {
    for (let i = 0; i < n; i++) ops.push({ k: "del", a: p + i, b: -1 });
    for (let j = 0; j < m; j++) ops.push({ k: "ins", a: -1, b: p + j });
  } else if (n > 0 || m > 0) {
    // dp[i][j] = LCS length of a[p+i..p+n) and b[p+j..p+m)
    const w = m + 1;
    const dp = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        dp[i * w + j] =
          a[p + i] === b[p + j] ? dp[(i + 1) * w + j + 1] + 1 : Math.max(dp[(i + 1) * w + j], dp[i * w + j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && a[p + i] === b[p + j]) {
        ops.push({ k: "eq", a: p + i, b: p + j });
        i++;
        j++;
      } else if (j < m && (i >= n || dp[i * w + j + 1] >= dp[(i + 1) * w + j])) {
        ops.push({ k: "ins", a: -1, b: p + j });
        j++;
      } else {
        ops.push({ k: "del", a: p + i, b: -1 });
        i++;
      }
    }
  }
  for (let i = s; i > 0; i--) ops.push({ k: "eq", a: a.length - i, b: b.length - i });
  return ops;
}

/** Words, runs of spaces, and single other characters. Hebrew letters count
 *  as word characters. */
export function tokens(line: string): string[] {
  return line.match(/\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]/gu) ?? [];
}

/** The changed parts of a removed/added line pair, GitHub style. */
export function wordDiff(a: string, b: string): [Seg[], Seg[]] {
  const ta = tokens(a);
  const tb = tokens(b);
  const left: Seg[] = [];
  const right: Seg[] = [];
  const push = (out: Seg[], t: string, ch: boolean) => {
    const last = out[out.length - 1];
    if (last && last.ch === ch) last.t += t;
    else out.push({ t, ch });
  };
  for (const op of align(ta, tb, MAX_WORD_CELLS)) {
    if (op.k === "eq") {
      push(left, ta[op.a], false);
      push(right, tb[op.b], false);
    } else if (op.k === "del") push(left, ta[op.a], true);
    else push(right, tb[op.b], true);
  }
  return [left, right];
}

/** Side-by-side rows: unchanged lines on both sides; a run of removed lines
 *  next to the run of added lines that replaced it, paired top to bottom. */
export function sideBySide(before: string, after: string): Row[] {
  const a = before.split("\n");
  const b = after.split("\n");
  const ops = align(a, b, MAX_CELLS);
  const rows: Row[] = [];
  let k = 0;
  while (k < ops.length) {
    const op = ops[k];
    if (op.k === "eq") {
      const segs = [{ t: a[op.a], ch: false }];
      rows.push({ kind: "eq", left: { no: op.a + 1, segs }, right: { no: op.b + 1, segs } });
      k++;
      continue;
    }
    const dels: number[] = [];
    const inss: number[] = [];
    while (k < ops.length && ops[k].k !== "eq") {
      if (ops[k].k === "del") dels.push(ops[k].a);
      else inss.push(ops[k].b);
      k++;
    }
    for (let r = 0; r < Math.max(dels.length, inss.length); r++) {
      const da = dels[r];
      const ib = inss[r];
      let left: Side = null;
      let right: Side = null;
      if (da !== undefined && ib !== undefined) {
        const [l, rr] = wordDiff(a[da], b[ib]);
        left = { no: da + 1, segs: l };
        right = { no: ib + 1, segs: rr };
      } else if (da !== undefined) {
        left = { no: da + 1, segs: [{ t: a[da], ch: true }] };
      } else {
        right = { no: ib + 1, segs: [{ t: b[ib], ch: true }] };
      }
      rows.push({ kind: "chg", left, right });
    }
  }
  return rows;
}

/** git's view: changed rows with `context` unchanged rows around each, the
 *  rest folded into gaps (`from`..`to`, row indexes, `to` exclusive) unless
 *  listed in `open` (by `from`) or `all` is set. */
export function hunks(rows: Row[], context = 3, open: Set<number> = new Set(), all = false): Item[] {
  if (all) return rows.map((row) => ({ type: "row", row }));
  const keep = new Array<boolean>(rows.length).fill(false);
  rows.forEach((r, i) => {
    if (r.kind === "chg") {
      for (let j = Math.max(0, i - context); j <= Math.min(rows.length - 1, i + context); j++) keep[j] = true;
    }
  });
  const out: Item[] = [];
  let i = 0;
  while (i < rows.length) {
    if (keep[i]) {
      out.push({ type: "row", row: rows[i] });
      i++;
      continue;
    }
    let j = i;
    while (j < rows.length && !keep[j]) j++;
    if (open.has(i)) for (let x = i; x < j; x++) out.push({ type: "row", row: rows[x] });
    else out.push({ type: "gap", from: i, to: j });
    i = j;
  }
  return out;
}

/** How many lines were removed and added. */
export function counts(rows: Row[]): { removed: number; added: number } {
  let removed = 0;
  let added = 0;
  for (const r of rows) {
    if (r.kind !== "chg") continue;
    if (r.left) removed++;
    if (r.right) added++;
  }
  return { removed, added };
}

/** The agent's blocks as one text, as the diff shows it. */
export const joinBlocks = (blocks: string[]) => blocks.join("\n\n");
