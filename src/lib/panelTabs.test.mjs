// `npm test`: the side panel's tab per project (panelTabs.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { parseTabs, tabKey, tabOf, withTab } from "./panelTabs.ts";

const A = tabKey(0, "/code/mulpex");
const B = tabKey(0, "/code/game3d");

test("a project never touched shows the Board, and so does no project", () => {
  assert.equal(tabOf({}, A), "board");
  assert.equal(tabOf({ [A]: "docs" }, null), "board");
});

test("each project keeps its own tab", () => {
  let t = withTab({}, A, "docs");
  t = withTab(t, B, "pins");
  assert.equal(tabOf(t, A), "docs");
  assert.equal(tabOf(t, B), "pins");
  t = withTab(t, A, "board");
  assert.equal(tabOf(t, A), "board");
  assert.equal(tabOf(t, B), "pins");
  assert.deepEqual(Object.keys(t), [B]);
});

test("the tab already showing changes nothing", () => {
  const t = withTab({}, A, "docs");
  assert.equal(withTab(t, A, "docs"), t);
  assert.equal(withTab(t, B, "board"), t);
});

test("the same folder on two hosts is two projects", () => {
  const t = withTab({}, tabKey(1, "/code/mulpex"), "roles");
  assert.equal(tabOf(t, A), "board");
});

test("a saved value round-trips, and rubbish is dropped", () => {
  const t = withTab({}, A, "explain");
  assert.deepEqual(parseTabs(JSON.parse(JSON.stringify(t))), t);
  assert.deepEqual(parseTabs({ [A]: "todo", [B]: 3 }), {});
  for (const v of [undefined, null, "docs", 1]) assert.deepEqual(parseTabs(v), {});
});
