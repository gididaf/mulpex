// `npm test`: a project's rows never repeat an id (rows.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { uniqueRows, withRow } from "./rows.ts";

const a = { id: 1, v: "a" };
const b = { id: 2, v: "b" };

test("a list with no repeats comes back as is", () => {
  const list = [a, b];
  assert.equal(uniqueRows(list), list);
});

test("a repeated id keeps its place and its last value", () => {
  assert.deepEqual(uniqueRows([a, b, { id: 1, v: "new" }]), [{ id: 1, v: "new" }, b]);
});

test("a row the list already has is replaced, a new one is added last", () => {
  assert.deepEqual(withRow([a, b], { id: 1, v: "x" }), [{ id: 1, v: "x" }, b]);
  assert.deepEqual(withRow([a], b), [a, b]);
});
