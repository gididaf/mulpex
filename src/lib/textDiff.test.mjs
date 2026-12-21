// `npm test`: the System Text Replacements diff (textDiff.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { sideBySide, hunks, counts, wordDiff, tokens } from "./textDiff.ts";

const text = (rows, side) => rows.map((r) => (r[side] ? r[side].segs.map((s) => s.t).join("") : null));

test("identical texts are all unchanged rows", () => {
  const rows = sideBySide("a\nb", "a\nb");
  assert.deepEqual(rows.map((r) => r.kind), ["eq", "eq"]);
  assert.deepEqual(counts(rows), { removed: 0, added: 0 });
});

test("a changed line sits next to its replacement, with the changed word marked", () => {
  const rows = sideBySide("one\nYou are Codex, an agent\nthree", "one\nTEST. You are Codex, an agent\nthree");
  assert.deepEqual(rows.map((r) => r.kind), ["eq", "chg", "eq"]);
  const r = rows[1];
  assert.equal(r.left.no, 2);
  assert.equal(r.right.no, 2);
  assert.deepEqual(r.left.segs, [{ t: "You are Codex, an agent", ch: false }]);
  assert.deepEqual(r.right.segs, [
    { t: "TEST. ", ch: true },
    { t: "You are Codex, an agent", ch: false },
  ]);
});

test("added and removed lines get an empty other side", () => {
  const rows = sideBySide("a\nb\nc", "a\nc\nd");
  assert.deepEqual(text(rows, "left"), ["a", "b", "c", null]);
  assert.deepEqual(text(rows, "right"), ["a", null, "c", "d"]);
  assert.deepEqual(counts(rows), { removed: 1, added: 1 });
});

test("hunks fold unchanged runs beyond the context, and open on request", () => {
  const before = Array.from({ length: 20 }, (_, i) => `l${i}`).join("\n");
  const after = before.replace("l10", "L10");
  const rows = sideBySide(before, after);
  const items = hunks(rows, 3);
  assert.deepEqual(items.map((x) => x.type), ["gap", "row", "row", "row", "row", "row", "row", "row", "gap"]);
  assert.deepEqual([items[0].from, items[0].to], [0, 7]);
  assert.equal(hunks(rows, 3, new Set([0])).filter((x) => x.type === "row").length, 14);
  assert.equal(hunks(rows, 3, new Set(), true).length, 20);
});

test("a rule on every line (OLD = ' ') stays fast and shows every line changed", () => {
  const before = Array.from({ length: 3000 }, (_, i) => `word ${i} more words here`).join("\n");
  const after = before.replaceAll(" ", "can you read this?");
  const t = Date.now();
  const rows = sideBySide(before, after);
  assert.ok(Date.now() - t < 3000, "took too long");
  assert.deepEqual(counts(rows), { removed: 3000, added: 3000 });
});

test("Hebrew counts as words", () => {
  assert.deepEqual(tokens("שלום עולם!"), ["שלום", " ", "עולם", "!"]);
  const [l, r] = wordDiff("שלום עולם", "שלום חבר");
  assert.deepEqual(l, [{ t: "שלום ", ch: false }, { t: "עולם", ch: true }]);
  assert.deepEqual(r, [{ t: "שלום ", ch: false }, { t: "חבר", ch: true }]);
});
