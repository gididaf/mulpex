import { test } from "node:test";
import assert from "node:assert/strict";
import { AGAIN_MS, ANSWER_MS, STALE_MS, TypingWatch } from "./typingWatch.ts";

const what = (v) => v.map((x) => x.what);

test("answered typing on a mirror that keeps up is quiet", () => {
  const w = new TypingWatch();
  w.opened("a");
  w.shows("a", 100, 0);
  w.sent("a", 1, 10);
  w.answered("a", 1, 100, 60);
  assert.deepEqual(w.tick(60 + ANSWER_MS * 3), []);
  assert.ok(w.idle());
});

test("no answer is said once it is overdue, whatever was typed after", () => {
  const w = new TypingWatch();
  w.opened("a");
  w.sent("a", 1, 0);
  w.sent("a", 2, 4000);
  assert.deepEqual(w.tick(ANSWER_MS - 1), []);
  assert.deepEqual(what(w.tick(ANSWER_MS)), ["unanswered"]);
  w.forget("a");
  assert.deepEqual(w.tick(ANSWER_MS * 2), []);
});

test("a row with no mirror hears no answers, so none are missed", () => {
  const w = new TypingWatch();
  w.sent("b", 1, 0);
  assert.deepEqual(w.tick(ANSWER_MS * 9), []);
  w.opened("b");
  w.sent("b", 2, 0);
  w.closed("b");
  assert.deepEqual(w.tick(ANSWER_MS * 9), []);
});

test("a mirror behind its host is taken again, then the link is", () => {
  const w = new TypingWatch();
  w.opened("a");
  w.shows("a", 100, 0);
  w.sent("a", 1, 1000);
  w.answered("a", 1, 500, 1100);
  assert.deepEqual(w.tick(1100 + STALE_MS - 1), []);
  // Still arriving: a slow link is not a frozen one.
  w.shows("a", 200, 3000);
  assert.deepEqual(w.tick(3000 + STALE_MS - 1), []);
  assert.deepEqual(what(w.tick(3000 + STALE_MS)), ["stale"]);
  w.opened("a");
  w.shows("a", 200, 6500);
  w.sent("a", 2, 6600);
  w.answered("a", 2, 600, 6700);
  assert.ok(6700 + STALE_MS < 3000 + STALE_MS + AGAIN_MS);
  assert.deepEqual(what(w.tick(6700 + STALE_MS)), ["still-stale"]);
});

test("a mirror that caught up, or still opens, is not stale", () => {
  const w = new TypingWatch();
  w.opened("a");
  w.answered("a", 1, 500, 0);
  assert.deepEqual(w.tick(STALE_MS * 2), [], "nothing shown yet");
  w.shows("a", 500, STALE_MS * 2);
  assert.deepEqual(w.tick(STALE_MS * 5), []);
  assert.ok(w.idle());
});
