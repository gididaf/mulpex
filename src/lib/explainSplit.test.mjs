// `npm test`: splitting an Explain answer at its ```for-claude block (explainSplit.ts).

import { test } from "node:test";
import assert from "node:assert/strict";
import { splitAnswer } from "./explainSplit.ts";

test("a plain answer has no prompt", () => {
  assert.deepEqual(splitAnswer("**כן.** זה ככה.", false), { body: "**כן.** זה ככה.", prompt: null, pending: false });
});

test("a closed block becomes the prompt, the rest the body", () => {
  const t = "אשלח לו את זה.\n\n```for-claude\nKeep both pickup options.\nAdd a note.\n```\n";
  assert.deepEqual(splitAnswer(t, false), {
    body: "אשלח לו את זה.",
    prompt: "Keep both pickup options.\nAdd a note.",
    pending: false,
  });
  assert.equal(splitAnswer(t, true).prompt, "Keep both pickup options.\nAdd a note.");
});

test("while the block streams in, it is pending and hidden", () => {
  assert.deepEqual(splitAnswer("אשלח.\n\n```for-claude\nKeep bo", true), { body: "אשלח.", prompt: null, pending: true });
});

test("a half-typed fence at the end is hidden while streaming", () => {
  for (const tail of ["`", "``", "```", "```for", "```for-claude"]) {
    const r = splitAnswer(`אשלח.\n\n${tail}`, true);
    assert.equal(r.body.includes("`"), false, tail);
    assert.equal(r.pending, true, tail);
  }
});

test("other code blocks are left alone", () => {
  const t = "למשל:\n\n```ts\nconst x = 1;\n```\n";
  assert.deepEqual(splitAnswer(t, false), { body: t, prompt: null, pending: false });
});

test("an unclosed block at the end still gives the prompt once done", () => {
  assert.equal(splitAnswer("אשלח.\n```for-claude\nDo it.", false).prompt, "Do it.");
});

test("an empty block offers nothing", () => {
  assert.equal(splitAnswer("x\n```for-claude\n```", false).prompt, null);
});
